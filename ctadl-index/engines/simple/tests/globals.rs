//! Globals as roots. A static field `$C.f`
//! is a root of its own, `Base::Global(C, f)`, that either side of an
//! `assign` may name. It is a symbolic value, published by every procedure
//! that mentions it, left as it is by the renaming at a call, and never the
//! subject of a guard.
//!
//! Facts about globals pool in the global frame, a pseudo-procedure:
//!
//! - **up:** a value at a global path in any procedure, under any condition,
//!   holds in the frame under `{true}`, and so does an edge between two
//!   globals, as a frame edge;
//! - **read through:** a procedure with a read edge `x ⊇ k`, where `x` is
//!   not a global and `k` is a global path `$g.p` or a prefix of one (`$g.p
//!   = k.rest`), gets the frame's values at `$g.p` at `x.rest`, under the
//!   read edge's condition. It never holds them at `$g.p` itself.
//!
//! So the frame is context-insensitive on the write side: no summary
//! publishes a value at a global path or an edge between two globals, and a
//! flow from a parameter into a global is published under `{true}`, whatever
//! its guard, and pools under `{true}` at every call, whatever the call's
//! condition. A flow out of a global into a parameter or return keeps its
//! condition.

use std::collections::{BTreeMap, BTreeSet};

use ctadl_index::facts::FlowVariable;
use ctadl_index_simple::access_path::{AccessPath, Base, BaseExt, PtVal, Show};
use ctadl_index_simple::analysis::{HybridAnalysis, run_hybrid};
use ctadl_index_simple::cond::{Cond, Conds, HybridSummary};
use ctadl_index_simple::ir::*;
use ctadl_index_simple::names::{self, alloc, cx, sig, stmt, ty, var};

mod common;

fn p(x: &str) -> Proc {
    names::proc_(x)
}

fn frame() -> Proc {
    GLOBAL_FRAME
}

/// Appends `in_proc` rows with consecutive line numbers per procedure, so the
/// programs below read like their source.
#[derive(Default)]
struct B {
    prog: Program,
    lines: BTreeMap<String, usize>,
}

impl B {
    /// The program built, its virtual calls devirtualized as the simple
    /// design's rules do ([`Program::apply_cha_k1`]).
    fn finish(mut self) -> Program {
        self.prog.apply_cha_k1();
        self.prog
    }

    fn proc_(&mut self, name: &str, formals: &[&str]) {
        self.prog.procedure.push((p(name),));
        for (i, f) in formals.iter().enumerate() {
            self.prog.formal.push((p(name), i as ArgIdx, var(f)));
        }
    }

    fn entry(&mut self, name: &str, formals: &[&str]) {
        self.proc_(name, formals);
        self.prog.entry.push((p(name),));
    }

    fn stmt(&mut self, st: &str, owner: &str) {
        let n = self.lines.entry(owner.to_string()).or_insert(0);
        self.prog.in_proc.push((stmt(st), p(owner), *n));
        *n += 1;
    }

    /// `y.d = x.src`, both paths of fields. A `&str` root is a local;
    /// [`global`] names a static field.
    fn assign(
        &mut self,
        st: &str,
        owner: &str,
        y: impl IntoRoot,
        d: &[&str],
        x: impl IntoRoot,
        src: &[&str],
    ) {
        self.stmt(st, owner);
        self.prog
            .push_assign(stmt(st), y, fields(d), x, fields(src));
    }

    fn alloc(&mut self, st: &str, owner: &str, var_: &str, site: &str, ty_: &str) {
        self.stmt(st, owner);
        self.prog.alloc.push((stmt(st), var(var_), alloc(site)));
        self.prog.alloc_type.push((alloc(site), ty(ty_)));
    }

    fn call(&mut self, st: &str, owner: &str, callee: &str, args: &[&str]) {
        self.stmt(st, owner);
        self.prog.direct_call.push((stmt(st), p(callee)));
        for (i, a) in args.iter().enumerate() {
            self.prog
                .actual_arg
                .push((stmt(st), i as ArgIdx, var(a), fields(&[])));
        }
    }

    fn ret(&mut self, owner: &str, var_: &str) {
        self.prog.ret.push((p(owner), 0, var(var_)));
    }

    /// `ret = recv.poly(args…)`, a critical call: `recv` is operand 0.
    fn vcall(&mut self, st: &str, owner: &str, recv: &str, args: &[&str], ret: &str) {
        self.stmt(st, owner);
        self.prog
            .virtual_call
            .push((stmt(st), var(recv), sig("poly(Obj)")));
        for (i, a) in std::iter::once(&recv).chain(args).enumerate() {
            self.prog
                .actual_arg
                .push((stmt(st), i as ArgIdx, var(a), fields(&[])));
        }
        self.prog.bind_ret.push((stmt(st), 0, var(ret)));
    }
}

/// `Y.poly(this, obj) { return obj; }`, `Z.poly(this, obj) { }`, and the
/// lookup table that dispatches `poly` on a `Y` or a `Z` to them: two CHA
/// targets, so every `poly` call is critical.
fn poly_lib() -> B {
    let mut b = B::default();
    b.prog.lookup = vec![
        (ty("Y"), sig("poly(Obj)"), p("Y.poly")),
        (ty("Z"), sig("poly(Obj)"), p("Z.poly")),
    ];
    b.proc_("Y.poly", &["this@Y", "obj@Y"]);
    b.ret("Y.poly", "obj@Y");
    b.proc_("Z.poly", &["this@Z", "obj@Z"]);
    b
}

/// `$t.f.path…`
fn gp(t: &str, f: &str, path: &[&str]) -> AccessPath {
    AccessPath::with_accessors(global(t, f), fields(path))
}

fn lv(var: &str) -> AccessPath {
    AccessPath::var(var)
}

fn rendered(summaries: &BTreeMap<Proc, HybridSummary>, proc_: &str) -> Vec<String> {
    summaries
        .get(&p(proc_))
        .map(|s| s.iter().map(|g| g.show(cx(p(proc_))).to_string()).collect())
        .unwrap_or_default()
}

/// The concrete values (allocations and constants) `w` holds in `proc_`,
/// under any condition, rendered. Symbolic values are left out: a reader of
/// `$C.f` also holds the symbolic `$C.f` itself.
fn objs(h: &HybridAnalysis, proc_: &Proc, w: &AccessPath) -> BTreeSet<String> {
    h.points()
        .iter()
        .filter(|(q, k, v, _)| q == proc_ && k == w && !v.is_path())
        .map(|(_, _, v, _)| v.show(cx(*proc_)).to_string())
        .collect()
}

/// [`objs`], keeping only the values that hold unconditionally.
fn always_objs(h: &HybridAnalysis, proc_: &Proc, w: &AccessPath) -> BTreeSet<String> {
    h.points()
        .iter()
        .filter(|(q, k, v, cs)| q == proc_ && k == w && !v.is_path() && cs.holds_always())
        .map(|(_, _, v, _)| v.show(cx(*proc_)).to_string())
        .collect()
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

fn is_global(b: &FlowVariable) -> bool {
    matches!(b.base(), Base::Global(..))
}

/// Every frame `points` row whose value is a path rooted somewhere other
/// than a global, rendered. The frame belongs to no procedure, so a
/// procedure's parameter, return, local or call vertex means nothing there.
fn frame_non_global_paths(h: &HybridAnalysis) -> Vec<String> {
    h.points()
        .iter()
        .filter(|(q, _, v, _)| *q == frame() && matches!(v, PtVal::Path(w) if !is_global(&w.base)))
        .map(|(_, k, v, _)| format!("{} ∋ {}", k.show(cx(frame())), v.show(cx(frame()))))
        .collect()
}

/// Every `points` row of `proc_` keyed at a global path, rendered. A reader
/// reads the frame through its read edges, so it holds none of these unless
/// it stores into the global itself.
fn global_keyed(h: &HybridAnalysis, proc_: &Proc) -> Vec<String> {
    h.points()
        .iter()
        .filter(|(q, k, _, _)| q == proc_ && is_global(&k.base))
        .map(|(_, k, v, cs)| format!("{} ∋ {} {cs:?}", k.show(cx(*proc_)), v.show(cx(*proc_))))
        .collect()
}

/// Every `pub_points` row of `proc_` keyed at a global path, rendered.
fn pub_points_at_globals(h: &HybridAnalysis, proc_: &Proc) -> Vec<String> {
    h.pub_points()
        .iter()
        .filter(|(q, k, _, _)| q == proc_ && is_global(&k.base))
        .map(|(_, k, v, cs)| format!("{} ∋ {} {cs:?}", k.show(cx(*proc_)), v.show(cx(*proc_))))
        .collect()
}

/// Every published fact of `proc_` that mentions a global, as key or value.
fn published_about_globals(h: &HybridAnalysis, proc_: &Proc) -> Vec<String> {
    let mentions = |v: &PtVal| matches!(v, PtVal::Path(w) if is_global(&w.base));
    let cx = cx(*proc_);
    let points = h
        .pub_points()
        .iter()
        .filter(|(q, k, v, _)| q == proc_ && (is_global(&k.base) || mentions(v)))
        .map(|(_, k, v, cs)| format!("pub_points: {} ∋ {} {cs:?}", k.show(cx), v.show(cx)));
    let edges = h
        .pub_edge()
        .iter()
        .filter(|(q, a, b, _)| q == proc_ && (is_global(&a.base) || is_global(&b.base)))
        .map(|(_, a, b, cs)| format!("pub_edge: {} ⊇ {} {cs:?}", a.show(cx), b.show(cx)));
    points.chain(edges).collect()
}

// =========================================================================
// The programs
// =========================================================================

/// ```text
/// init() { y = new Y; $C.f = y; }                  // entry
/// use()  { r = $C.f; o = new Obj; res = r.poly(o); }   // entry
/// ```
fn static_receiver_program() -> Program {
    let mut b = poly_lib();
    b.entry("init", &[]);
    b.alloc("I1", "init", "y", "lY", "Y");
    b.assign("I2", "init", global("C", "f"), &[], "y", &[]); // $C.f = y
    b.entry("use", &[]);
    b.assign("U1", "use", "r", &[], global("C", "f"), &[]); // r = $C.f
    b.alloc("U2", "use", "o", "lo", "Obj");
    b.vcall("U3", "use", "r", &["o"], "res"); // res = r.poly(o)
    b.finish()
}

/// ```text
/// p() { a = new A; $C.f = a; }
/// q() { x = $C.f; }
/// ```
fn store_and_unrelated_load_program() -> Program {
    let mut b = B::default();
    b.proc_("p", &[]);
    b.alloc("P1", "p", "a", "lA", "A");
    b.assign("P2", "p", global("C", "f"), &[], "a", &[]); // $C.f = a
    b.proc_("q", &[]);
    b.assign("Q1", "q", "x", &[], global("C", "f"), &[]); // x = $C.f
    b.finish()
}

/// ```text
/// set(v)   { $C.f = v; }
/// main()   { a = new A; set(a); }   // entry
/// reader() { x = $C.f; }            // entry
/// ```
fn published_root_program() -> Program {
    let mut b = B::default();
    b.proc_("set", &["v"]);
    b.assign("S1", "set", global("C", "f"), &[], "v", &[]); // $C.f = v
    b.entry("main", &[]);
    b.alloc("M1", "main", "a", "lA", "A");
    b.call("M2", "main", "set", &["a"]);
    b.entry("reader", &[]);
    b.assign("R1", "reader", "x", &[], global("C", "f"), &[]); // x = $C.f
    b.finish()
}

/// ```text
/// m() { t = $C.f; $D.g = t; }
/// n() { a = new A; $C.f = a; }
/// r() { x = $D.g; }
/// ```
fn global_to_global_program() -> Program {
    let mut b = B::default();
    b.proc_("m", &[]);
    b.assign("M1", "m", "t", &[], global("C", "f"), &[]); // t = $C.f
    b.assign("M2", "m", global("D", "g"), &[], "t", &[]); // $D.g = t
    b.proc_("n", &[]);
    b.alloc("N1", "n", "a", "lA", "A");
    b.assign("N2", "n", global("C", "f"), &[], "a", &[]); // $C.f = a
    b.proc_("r", &[]);
    b.assign("R1", "r", "x", &[], global("D", "g"), &[]); // x = $D.g
    b.finish()
}

/// ```text
/// h(x, v)  { t = x.poly(v); $C.f = t; }   // $C.f ⊇ v only if x : Y
/// mainY()  { r = new Y; o = new Obj; h(r, o); }
/// mainZ()  { r = new Z; o = new Obj; h(r, o); }
/// reader() { y = $C.f; }
/// ```
fn conditional_store_program() -> Program {
    let mut b = poly_lib();
    b.proc_("h", &["x", "v"]);
    b.vcall("H1", "h", "x", &["v"], "t"); // t = x.poly(v)
    b.assign("H2", "h", global("C", "f"), &[], "t", &[]); // $C.f = t
    for (main, ty) in [("mainY", "Y"), ("mainZ", "Z")] {
        b.entry(main, &[]);
        b.alloc(&format!("{main}1"), main, "r", &format!("lr@{main}"), ty);
        b.alloc(&format!("{main}2"), main, "o", &format!("lo@{main}"), "Obj");
        b.call(&format!("{main}3"), main, "h", &["r", "o"]);
    }
    b.entry("reader", &[]);
    b.assign("R1", "reader", "y", &[], global("C", "f"), &[]); // y = $C.f
    b.finish()
}

/// ```text
/// w()  { a = new A; $C.f = a; b = new B; $D.g = b; }
/// rd() { x = $C.f; }               // reads $C.f only
/// st() { c = new O; $D.g = c; }    // names $D.g only as a destination
/// ```
fn keyed_by_path_program() -> Program {
    let mut b = B::default();
    b.proc_("w", &[]);
    b.alloc("W1", "w", "a", "lA", "A");
    b.assign("W2", "w", global("C", "f"), &[], "a", &[]); // $C.f = a
    b.alloc("W3", "w", "b", "lB", "B");
    b.assign("W4", "w", global("D", "g"), &[], "b", &[]); // $D.g = b
    b.proc_("rd", &[]);
    b.assign("R1", "rd", "x", &[], global("C", "f"), &[]); // x = $C.f
    b.proc_("st", &[]);
    b.alloc("S1", "st", "c", "lO", "O");
    b.assign("S2", "st", global("D", "g"), &[], "c", &[]); // $D.g = c
    b.finish()
}

/// ```text
/// p() { o = new O; a = new A; o.g = a; $C.f = o; }
/// q() { y = $C.f.g; }
/// ```
fn field_of_global_program() -> Program {
    let mut b = B::default();
    b.proc_("p", &[]);
    b.alloc("P1", "p", "o", "lO", "O");
    b.alloc("P2", "p", "a", "lA", "A");
    b.assign("P3", "p", "o", &["g"], "a", &[]); // o.g = a
    b.assign("P4", "p", global("C", "f"), &[], "o", &[]); // $C.f = o
    b.proc_("q", &[]);
    b.assign("Q1", "q", "y", &[], global("C", "f"), &["g"]); // y = $C.f.g
    b.finish()
}

/// ```text
/// k(x)   { $C.f = x; r = $C.f; o = new Obj; res = r.poly(o); }
/// main() { y = new Y; k(y); }   // entry
/// ```
///
/// The receiver holds both the global `$C.f` and, through it, `par_0@k`:
/// demand and the guard must go to the parameter, never to the global.
fn global_and_param_receiver_program() -> Program {
    let mut b = poly_lib();
    b.proc_("k", &["x"]);
    b.assign("K1", "k", global("C", "f"), &[], "x", &[]); // $C.f = x
    b.assign("K2", "k", "r", &[], global("C", "f"), &[]); // r = $C.f
    b.alloc("K3", "k", "o", "lo", "Obj");
    b.vcall("K4", "k", "r", &["o"], "res"); // res = r.poly(o)
    b.entry("main", &[]);
    b.alloc("M1", "main", "y", "lY", "Y");
    b.call("M2", "main", "k", &["y"]);
    b.finish()
}

/// ```text
/// p()   { a = new A; $C.f = a; }
/// q()   { x = $C.f; }
/// top() { q(); }               // entry
/// ```
fn reader_called_program() -> Program {
    let mut b = B::default();
    b.proc_("p", &[]);
    b.alloc("P1", "p", "a", "lA", "A");
    b.assign("P2", "p", global("C", "f"), &[], "a", &[]); // $C.f = a
    b.proc_("q", &[]);
    b.assign("Q1", "q", "x", &[], global("C", "f"), &[]); // x = $C.f
    b.entry("top", &[]);
    b.call("T1", "top", "q", &[]);
    b.finish()
}

/// ```text
/// p()   { a = new A; $C.f = a; }
/// top() { p(); }               // entry
/// q()   { x = $C.f; }
/// ```
fn storer_called_program() -> Program {
    let mut b = B::default();
    b.proc_("p", &[]);
    b.alloc("P1", "p", "a", "lA", "A");
    b.assign("P2", "p", global("C", "f"), &[], "a", &[]); // $C.f = a
    b.entry("top", &[]);
    b.call("T1", "top", "p", &[]);
    b.proc_("q", &[]);
    b.assign("Q1", "q", "x", &[], global("C", "f"), &[]); // x = $C.f
    b.finish()
}

/// ```text
/// h(x)     { o = new Obj; t = x.poly(o); $C.f = t; }   // $C.f ∋ lo@h only if x : Y
/// mainY()  { r = new Y; h(r); }
/// mainZ()  { r = new Z; h(r); }
/// reader() { y = $C.f; }
/// ```
///
/// [`conditional_store_program`] with the stored object allocated in `h`, so
/// the guarded fact `h` publishes is a `pub_points`, not a `pub_edge`.
fn guarded_alloc_store_program() -> Program {
    let mut b = poly_lib();
    b.proc_("h", &["x"]);
    b.alloc("H1", "h", "o", "lo@h", "Obj");
    b.vcall("H2", "h", "x", &["o"], "t"); // t = x.poly(o)
    b.assign("H3", "h", global("C", "f"), &[], "t", &[]); // $C.f = t
    for (main, ty) in [("mainY", "Y"), ("mainZ", "Z")] {
        b.entry(main, &[]);
        b.alloc(&format!("{main}1"), main, "r", &format!("lr@{main}"), ty);
        b.call(&format!("{main}2"), main, "h", &["r"]);
    }
    b.entry("reader", &[]);
    b.assign("R1", "reader", "y", &[], global("C", "f"), &[]); // y = $C.f
    b.finish()
}

/// ```text
/// init() { $C.f = $D.h; }            // the frame edge $C.f ⊇ $D.h
/// st()   { v = new V; $C.f.g = v; }  // so $D.h.g ⊇ v
/// rd()   { y = $D.h.g; }
/// ```
fn store_through_frame_alias_program() -> Program {
    let mut b = B::default();
    b.proc_("init", &[]);
    b.assign("I1", "init", global("C", "f"), &[], global("D", "h"), &[]); // $C.f = $D.h
    b.proc_("st", &[]);
    b.alloc("S1", "st", "v", "lV", "V");
    b.assign("S2", "st", global("C", "f"), &["g"], "v", &[]); // $C.f.g = v
    b.proc_("rd", &[]);
    b.assign("R1", "rd", "y", &[], global("D", "h"), &["g"]); // y = $D.h.g
    b.finish()
}

/// ```text
/// p() { o = new O; a = new A; o.g = a; $C.f = o; }
/// q() { x = $C.f; y = x.g; }
/// ```
fn read_through_prefix_program() -> Program {
    let mut b = B::default();
    b.proc_("p", &[]);
    b.alloc("P1", "p", "o", "lO", "O");
    b.alloc("P2", "p", "a", "lA", "A");
    b.assign("P3", "p", "o", &["g"], "a", &[]); // o.g = a
    b.assign("P4", "p", global("C", "f"), &[], "o", &[]); // $C.f = o
    b.proc_("q", &[]);
    b.assign("Q1", "q", "x", &[], global("C", "f"), &[]); // x = $C.f
    b.assign("Q2", "q", "y", &[], "x", &["g"]); // y = x.g
    b.finish()
}

/// ```text
/// w()    { a = new A; $C.f = a; }
/// q(x)   { y = x.poly(x); y.f = $C.f; }   // y ∋ par_0@q only if x : Y
/// main() { o = new Y; q(o); }             // entry
/// ```
///
/// The store rule turns `y.f ⊇ $C.f` into the read edge
/// `par_0@q.f ⊇ $C.f if par_0@q : Y`: a read of a global that is
/// itself guarded.
fn guarded_read_program() -> Program {
    let mut b = poly_lib();
    b.proc_("w", &[]);
    b.alloc("W1", "w", "a", "lA", "A");
    b.assign("W2", "w", global("C", "f"), &[], "a", &[]); // $C.f = a
    b.proc_("q", &["x"]);
    b.vcall("Q1", "q", "x", &["x"], "y"); // y = x.poly(x)
    b.assign("Q2", "q", "y", &["f"], global("C", "f"), &[]); // y.f = $C.f
    b.entry("main", &[]);
    b.alloc("M1", "main", "o", "lY", "Y");
    b.call("M2", "main", "q", &["o"]);
    b.finish()
}

/// ```text
/// h(x)   { o = new Obj; t = x.poly(o); $C.f = t;      // $C.f ∋ lo@h if x : Y
///          u0 = o; …; uK = u(K-1); $C.f = uK; }       // $C.f ∋ lo@h always
/// main() { y = new Y; h(y); }                         // entry
/// ```
///
/// Both stores give `h` the value `lo@h` at `$C.f`, the second always but
/// `k + 1` copies later, so for a long chain the guarded value comes first.
fn late_unconditional_store_program(k: usize) -> Program {
    let mut b = poly_lib();
    b.proc_("h", &["x"]);
    b.alloc("H0", "h", "o", "lo@h", "Obj");
    b.vcall("H1", "h", "x", &["o"], "t"); // t = x.poly(o)
    b.assign("H2", "h", global("C", "f"), &[], "t", &[]); // $C.f = t
    let mut prev = "o".to_string();
    for i in 0..k {
        let u = format!("u{i}");
        b.assign(&format!("HU{i}"), "h", u.as_str(), &[], prev.as_str(), &[]);
        prev = u;
    }
    b.assign("H3", "h", global("C", "f"), &[], prev.as_str(), &[]); // $C.f = uK
    b.entry("main", &[]);
    b.alloc("M0", "main", "y", "lY", "Y");
    b.call("M1", "main", "h", &["y"]);
    b.finish()
}

/// ```text
/// w()    { a = new A; $C.f = a; }
/// h(x)   { d = $D.g; t = x.poly(d); t.f = $C.f;   // $D.g.f ⊇ $C.f if x : Y
///          v0 = $D.g; …; vK = v(K-1); vK.f = $C.f; }  // $D.g.f ⊇ $C.f always
/// main() { y = new Y; h(y); }                      // entry
/// ```
///
/// The store rule makes both stores the edge `$D.g.f ⊇ $C.f` in `h`, the
/// second always but `k + 1` copies later, so for a long chain the guarded
/// edge comes first.
fn late_unconditional_read_program(k: usize) -> Program {
    let mut b = poly_lib();
    b.proc_("w", &[]);
    b.alloc("W1", "w", "a", "lA", "A");
    b.assign("W2", "w", global("C", "f"), &[], "a", &[]); // $C.f = a
    b.proc_("h", &["x"]);
    b.assign("H0", "h", "d", &[], global("D", "g"), &[]); // d = $D.g
    b.vcall("H1", "h", "x", &["d"], "t"); // t = x.poly(d)
    b.assign("H2", "h", "t", &["f"], global("C", "f"), &[]); // t.f = $C.f
    b.assign("HV", "h", "v0", &[], global("D", "g"), &[]); // v0 = $D.g
    let mut prev = "v0".to_string();
    for i in 1..=k {
        let v = format!("v{i}");
        b.assign(&format!("HV{i}"), "h", v.as_str(), &[], prev.as_str(), &[]);
        prev = v;
    }
    b.assign("H3", "h", prev.as_str(), &["f"], global("C", "f"), &[]); // vK.f = $C.f
    b.entry("main", &[]);
    b.alloc("M0", "main", "y", "lY", "Y");
    b.call("M1", "main", "h", &["y"]);
    b.finish()
}

/// ```text
/// w()      { a = new A; $C.f = a; }
/// q(x)     { y = $C.f; r = x.poly(y); return r; }   // ret ∋ $C.f only if x : Y
/// mainY()  { o = new Y; s = q(o); }
/// mainZ()  { o = new Z; s = q(o); }
/// ```
fn guarded_read_into_ret_program() -> Program {
    let mut b = poly_lib();
    b.proc_("w", &[]);
    b.alloc("W1", "w", "a", "lA", "A");
    b.assign("W2", "w", global("C", "f"), &[], "a", &[]); // $C.f = a
    b.proc_("q", &["x"]);
    b.assign("Q1", "q", "y", &[], global("C", "f"), &[]); // y = $C.f
    b.vcall("Q2", "q", "x", &["y"], "r"); // r = x.poly(y)
    b.ret("q", "r");
    for (main, ty) in [("mainY", "Y"), ("mainZ", "Z")] {
        b.entry(main, &[]);
        b.alloc(&format!("{main}1"), main, "o", &format!("lo@{main}"), ty);
        b.stmt(&format!("{main}2"), main);
        b.prog.direct_call.push((stmt(&format!("{main}2")), p("q")));
        b.prog
            .actual_arg
            .push((stmt(&format!("{main}2")), 0, var("o"), fields(&[])));
        b.prog.bind_ret.push((stmt(&format!("{main}2")), 0, var("s")));
    }
    b.finish()
}

/// ```text
/// Y.put(this, obj) { $C.f = obj; }    Z.put(this, obj) { }
/// q(x)   { a = new A; x.put(a); }     // $C.f ∋ lA only if x : Y
/// main() { y = new Y; q(y); }         // entry
/// ```
///
/// `put`'s summary `$C.f ⊇ par_1` holds always, but `q` instantiates it
/// under the guard that decided the call. `main` is there to witness `Y.put`.
fn store_under_guarded_call_program() -> Program {
    let mut b = B::default();
    b.prog.lookup = vec![
        (ty("Y"), sig("put(Obj)"), p("Y.put")),
        (ty("Z"), sig("put(Obj)"), p("Z.put")),
    ];
    b.proc_("Y.put", &["this@Y", "obj@Y"]);
    b.assign("YP1", "Y.put", global("C", "f"), &[], "obj@Y", &[]); // $C.f = obj
    b.proc_("Z.put", &["this@Z", "obj@Z"]);
    b.proc_("q", &["x"]);
    b.alloc("Q1", "q", "a", "lA", "A");
    b.stmt("Q2", "q");
    b.prog
        .virtual_call
        .push((stmt("Q2"), var("x"), sig("put(Obj)")));
    for (i, a) in ["x", "a"].iter().enumerate() {
        b.prog
            .actual_arg
            .push((stmt("Q2"), i as ArgIdx, var(a), fields(&[])));
    }
    b.entry("main", &[]);
    b.alloc("M1", "main", "y", "lY", "Y");
    b.call("M2", "main", "q", &["y"]);
    b.finish()
}

/// ```text
/// init() { a = new A; $E.e = a; }
/// st()   { $M.m.g = $E.e; }                 // the frame's store $M.m.g ⊇ $E.e
/// ld()   { t = $M.m.h; $F.f = t; }          // the frame edge $F.f ⊇ $M.m.h
/// dec(x) { $M.m = x; }                      // dec: $M.m ∋ par_0@dec
/// main() { o = new O; b = new B; o.h = b; dec(o); y = o.g; }   // entry
/// rd()   { z = $F.f; }
/// ```
///
/// `$M.m` holds `dec`'s parameter, which the frame cannot hold, and the store
/// through it and the load from below it are frame edges, in no procedure.
fn frame_store_through_param_program() -> Program {
    let mut b = B::default();
    b.proc_("init", &[]);
    b.alloc("I1", "init", "a", "lA", "A");
    b.assign("I2", "init", global("E", "e"), &[], "a", &[]); // $E.e = a
    b.proc_("st", &[]);
    b.assign("S1", "st", global("M", "m"), &["g"], global("E", "e"), &[]); // $M.m.g = $E.e
    b.proc_("ld", &[]);
    b.assign("L1", "ld", "t", &[], global("M", "m"), &["h"]); // t = $M.m.h
    b.assign("L2", "ld", global("F", "f"), &[], "t", &[]); // $F.f = t
    b.proc_("dec", &["x"]);
    b.assign("D1", "dec", global("M", "m"), &[], "x", &[]); // $M.m = x
    b.entry("main", &[]);
    b.alloc("M1", "main", "o", "lO", "O");
    b.alloc("M2", "main", "b", "lB", "B");
    b.assign("M3", "main", "o", &["h"], "b", &[]); // o.h = b
    b.call("M4", "main", "dec", &["o"]);
    b.assign("M5", "main", "y", &[], "o", &["g"]); // y = o.g
    b.proc_("rd", &[]);
    b.assign("R1", "rd", "z", &[], global("F", "f"), &[]); // z = $F.f
    b.finish()
}

/// ```text
/// init() { a = new A; $E.e = a; }
/// cp()   { $A.a = $B.b; }                   // the frame edge $A.a ⊇ $B.b
/// st()   { $A.a.f.g = $E.e; }               // the frame's store $A.a.f.g ⊇ $E.e
/// dec(x) { $B.b.f = x; }                    // dec: $B.b.f ∋ par_0@dec
/// main() { o = new O; dec(o); y = o.g; }    // entry
/// ```
///
/// The store reaches `dec`'s parameter only through the frame edge: `$B.b.f`
/// holds it, so `$A.a.f` does, and the store below `$A.a.f` lands below it.
fn frame_store_through_aliased_param_program() -> Program {
    let mut b = B::default();
    b.proc_("init", &[]);
    b.alloc("I1", "init", "a", "lA", "A");
    b.assign("I2", "init", global("E", "e"), &[], "a", &[]); // $E.e = a
    b.proc_("cp", &[]);
    b.assign("C1", "cp", global("A", "a"), &[], global("B", "b"), &[]); // $A.a = $B.b
    b.proc_("st", &[]);
    b.assign("S1", "st", global("A", "a"), &["f", "g"], global("E", "e"), &[]); // $A.a.f.g = $E.e
    b.proc_("dec", &["x"]);
    b.assign("D1", "dec", global("B", "b"), &["f"], "x", &[]); // $B.b.f = x
    b.entry("main", &[]);
    b.alloc("M1", "main", "o", "lO", "O");
    b.call("M2", "main", "dec", &["o"]);
    b.assign("M3", "main", "y", &[], "o", &["g"]); // y = o.g
    b.finish()
}

fn all_programs() -> Vec<(&'static str, Program)> {
    vec![
        ("static_receiver", static_receiver_program()),
        (
            "store_and_unrelated_load",
            store_and_unrelated_load_program(),
        ),
        ("published_root", published_root_program()),
        ("global_to_global", global_to_global_program()),
        ("conditional_store", conditional_store_program()),
        ("keyed_by_path", keyed_by_path_program()),
        ("field_of_global", field_of_global_program()),
        (
            "global_and_param_receiver",
            global_and_param_receiver_program(),
        ),
        ("reader_called", reader_called_program()),
        ("storer_called", storer_called_program()),
        ("guarded_alloc_store", guarded_alloc_store_program()),
        (
            "store_through_frame_alias",
            store_through_frame_alias_program(),
        ),
        ("read_through_prefix", read_through_prefix_program()),
        ("guarded_read", guarded_read_program()),
        (
            "late_unconditional_store",
            late_unconditional_store_program(16),
        ),
        (
            "late_unconditional_read",
            late_unconditional_read_program(16),
        ),
        ("guarded_read_into_ret", guarded_read_into_ret_program()),
        (
            "store_under_guarded_call",
            store_under_guarded_call_program(),
        ),
        (
            "frame_store_through_param",
            frame_store_through_param_program(),
        ),
        (
            "frame_store_through_aliased_param",
            frame_store_through_aliased_param_program(),
        ),
    ]
}

// =========================================================================
// The tests
// =========================================================================

// The TaintBench case (`AccessibilityNodeInfoCompat.IMPL`): a virtual call
// on a receiver loaded from a static field. The frame holds `init`'s `lY` at
// `$C.f`, `use` reads `$C.f` and so gets it unconditionally, and the existing
// allocation-based `resolve` rule decides the call outright: `Y.poly`, under
// no guard, with no demand raised and no `Z.poly` decision.
#[test]
fn a_static_receiver_decides_without_demand() {
    let h = run_hybrid(&static_receiver_program());
    let s = stmt("U3");
    let decisions: Vec<_> = h.resolve().iter().filter(|(_, t, _, _)| *t == s).collect();
    assert!(
        decisions.iter().any(|(m, _, callee, cs)| *m == p("use")
            && *callee == p("Y.poly")
            && cs.holds_always()),
        "{decisions:?}"
    );
    assert!(
        !decisions
            .iter()
            .any(|(_, _, callee, _)| *callee == p("Z.poly")),
        "{decisions:?}"
    );
    assert!(
        !h.demand().iter().any(|(_, t, _)| *t == s),
        "{:?}",
        h.demand()
    );
    assert!(
        !h.demand_arg().iter().any(|(_, t, _)| *t == s),
        "{:?}",
        h.demand_arg()
    );
}

// The frame connects procedures that share no call edge: `p` stores `lA`
// into `$C.f`, which pools in the frame, and `q`, which reads `$C.f`, gets it
// back unconditionally.
#[test]
fn a_store_in_one_procedure_reaches_a_load_in_an_unrelated_one() {
    let h = run_hybrid(&store_and_unrelated_load_program());
    assert_eq!(
        always_objs(&h, &frame(), &gp("C", "f", &[])),
        set(&["{lA}"])
    );
    assert_eq!(objs(&h, &p("q"), &lv("x")), set(&["{lA}"]));
    assert_eq!(always_objs(&h, &p("q"), &lv("x")), set(&["{lA}"]));
}

// A global is in the published vocabulary of a procedure that mentions it,
// so `set(v) { $C.f = v; }` publishes `$C.f ⊇ par_0@set` and nothing else.
// The renaming at `main`'s call leaves `$C.f` as it is and puts `par_0` on
// the argument vertex, so `main` gets `$C.f ⊇ ⟨M2⟩:arg0`, and with it `lA`
// at `$C.f`, which pools in the frame and reaches an unrelated reader. The
// frame takes concrete values and globals only, never `set`'s `par_0`.
#[test]
fn a_global_is_a_published_root() {
    let h = run_hybrid(&published_root_program());
    let cf = global("C", "f");
    assert!(h.pub_root().contains(&(p("set"), cf)), "{:?}", h.pub_root());
    assert_eq!(rendered(&h.summaries(), "set"), ["$C.f ⊇ par_0@set"]);

    let instantiated = h
        .edge()
        .iter()
        .find(|(q, a, b, _)| {
            *q == p("main") && *a == gp("C", "f", &[]) && *b == AccessPath::arg(stmt("M2"), 0)
        })
        .map(|(_, _, _, cs)| cs.clone());
    assert!(
        instantiated.as_ref().is_some_and(Conds::holds_always),
        "{instantiated:?}"
    );
    assert_eq!(
        always_objs(&h, &p("main"), &gp("C", "f", &[])),
        set(&["{lA}"])
    );

    assert_eq!(
        always_objs(&h, &frame(), &gp("C", "f", &[])),
        set(&["{lA}"])
    );
    assert_eq!(frame_non_global_paths(&h), Vec::<String>::new());
    assert_eq!(objs(&h, &p("reader"), &lv("x")), set(&["{lA}"]));
}

// `m` copies `$C.f` into `$D.g` unconditionally: an edge between two
// globals, which belongs to the frame. `n` pools `lA` at `$C.f`, the frame
// edge carries it to `$D.g`, and `r`, which reads `$D.g` and nothing else,
// sees it.
#[test]
fn a_flow_between_globals_is_a_frame_edge() {
    let h = run_hybrid(&global_to_global_program());
    let frame_edge = h
        .edge()
        .iter()
        .find(|(q, a, b, _)| *q == frame() && *a == gp("D", "g", &[]) && *b == gp("C", "f", &[]))
        .map(|(_, _, _, cs)| cs.clone());
    assert!(
        frame_edge.as_ref().is_some_and(Conds::holds_always),
        "{frame_edge:?}; frame edges: {:?}",
        h.edge()
            .iter()
            .filter(|(q, ..)| *q == frame())
            .collect::<Vec<_>>()
    );
    assert_eq!(
        always_objs(&h, &frame(), &gp("D", "g", &[])),
        set(&["{lA}"])
    );
    assert_eq!(objs(&h, &p("r"), &lv("x")), set(&["{lA}"]));
}

// A store into a global from a parameter under a guard is published under
// `{true}`, its guard dropped: `$C.f ⊇ par_1@h`, not `… if par_0@h : Y`.
// Both callers instantiate it, `mainY` (passing a `Y`) and `mainZ` (passing a
// `Z`) alike, so the frame, and a reader of `$C.f`, hold `lo@mainY` and
// `lo@mainZ`. The guard bought `mainZ` nothing before; the frame is
// context-insensitive on the write side, as ctadl-rs's is.
#[test]
fn a_conditional_store_to_a_global_pools_at_every_caller() {
    let h = run_hybrid(&conditional_store_program());
    assert_eq!(rendered(&h.summaries(), "h"), ["$C.f ⊇ par_1@h"]);
    let cf = gp("C", "f", &[]);
    assert_eq!(always_objs(&h, &p("mainY"), &cf), set(&["{lo@mainY}"]));
    assert_eq!(always_objs(&h, &p("mainZ"), &cf), set(&["{lo@mainZ}"]));
    let both = set(&["{lo@mainY}", "{lo@mainZ}"]);
    assert_eq!(objs(&h, &frame(), &cf), both);
    assert_eq!(always_objs(&h, &frame(), &cf), both);
    assert_eq!(always_objs(&h, &p("reader"), &lv("y")), both);
    assert_eq!(frame_non_global_paths(&h), Vec::<String>::new());
    assert_eq!(global_guards(&h), Vec::<String>::new());
}

// The frame's values reach a procedure only through what it reads, and only
// at the read's destination. `rd` reads `$C.f` into `x`, so `x` holds `lA`,
// but `rd` holds nothing keyed at any global path: not `$C.f` (it reads the
// frame there rather than copying it), and not `$D.g`, which it never names.
// `st` names `$D.g` only as a store destination, so it reads nothing: its
// own `lO` is all it has at `$D.g`, never the frame's `lB`.
#[test]
fn reads_are_keyed_by_path() {
    let h = run_hybrid(&keyed_by_path_program());
    let (cf, dg) = (gp("C", "f", &[]), gp("D", "g", &[]));
    assert_eq!(always_objs(&h, &frame(), &cf), set(&["{lA}"]));
    assert_eq!(always_objs(&h, &frame(), &dg), set(&["{lB}", "{lO}"]));

    assert_eq!(objs(&h, &p("rd"), &lv("x")), set(&["{lA}"]));
    assert_eq!(global_keyed(&h, &p("rd")), Vec::<String>::new());

    assert_eq!(objs(&h, &p("st"), &dg), set(&["{lO}"]));
}

// A multi-segment source on a global: `p` stores `o` at `$C.f` after
// `o.g = a`, so destination-side congruence gives `$C.f.g ∋ lA` in `p`,
// which pools. `q` reads `$C.f.g`, gets `lA` there, and so `y = $C.f.g`
// holds `lA`.
#[test]
fn a_field_of_a_global_is_reached_through_congruence() {
    let h = run_hybrid(&field_of_global_program());
    assert_eq!(
        always_objs(&h, &frame(), &gp("C", "f", &["g"])),
        set(&["{lA}"])
    );
    assert_eq!(objs(&h, &p("q"), &lv("y")), set(&["{lA}"]));
}

/// Every guard of every condition the analysis holds that is stated over a
/// global path, rendered `relation: proc: guard`.
fn global_guards(h: &HybridAnalysis) -> Vec<String> {
    let mut out = Vec::new();
    let mut check = |rel: &str, q: &Proc, c: &Cond| {
        for g in c.guards() {
            if is_global(&g.path().base) {
                out.push(format!(
                    "{rel}: {}: {}",
                    names::names().function_name(*q),
                    g.show(cx(*q))
                ));
            }
        }
    };
    for (q, _, _, cs) in h.edge() {
        cs.iter().for_each(|c| check("edge", q, c));
    }
    for (q, _, _, cs) in h.points() {
        cs.iter().for_each(|c| check("points", q, c));
    }
    for (q, _, c) in h.raw() {
        check("raw", q, c);
    }
    for (q, _, _, cs) in h.resolve() {
        cs.iter().for_each(|c| check("resolve", q, c));
    }
    for (q, _, _, cs) in h.pub_edge() {
        cs.iter().for_each(|c| check("pub_edge", q, c));
    }
    for (q, _, _, cs) in h.pub_points() {
        cs.iter().for_each(|c| check("pub_points", q, c));
    }
    for (q, _, _, cs) in h.call_site() {
        cs.iter().for_each(|c| check("call_site", q, c));
    }
    for (q, g) in h.open_guard() {
        if is_global(&g.path().base) {
            out.push(format!(
                "open_guard: {}: {}",
                names::names().function_name(*q),
                g.show(cx(*q))
            ));
        }
    }
    out
}

// A global is always closed: no guard is ever stated over a global path,
// in any relation, in any of the programs above. The check is not vacuous:
// each program must have some `points` row keyed at a global.
// `global_and_param_receiver` is the sharp case, a receiver that holds both
// `$C.f` and `par_0@k`, where the guard must name the parameter.
#[test]
fn a_global_never_appears_in_a_guard() {
    let mut failures = Vec::new();
    for (name, prog) in all_programs() {
        let h = run_hybrid(&prog);
        if !h.points().iter().any(|(_, k, _, _)| is_global(&k.base)) {
            failures.push(format!("{name}: no points row keyed at a global"));
        }
        let bad = global_guards(&h);
        if !bad.is_empty() {
            failures.push(format!("{name}: {bad:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));

    // In `global_and_param_receiver`, the decision for `K4` is `Y.poly`,
    // guarded on `par_0@k` and discharged at `main`.
    let h = run_hybrid(&global_and_param_receiver_program());
    assert!(
        h.resolve()
            .iter()
            .any(|(m, s, callee, _)| *m == p("k") && *s == stmt("K4") && *callee == p("Y.poly")),
        "{:?}",
        h.resolve()
    );
}

// A global is a symbolic value but never a placeholder: a reader of `$C.f`
// holds the value `$C.f` itself, and no program here holds a per-call vertex
// as a value.
#[test]
fn globals_are_values_not_placeholders() {
    let h = run_hybrid(&static_receiver_program());
    let r = h.points().iter().find(|(q, k, v, _)| {
        *q == p("use") && *k == lv("r") && *v == PtVal::Path(gp("C", "f", &[]))
    });
    assert!(r.is_some(), "use: r ∋ $C.f missing");
    common::assert_no_placeholder_values(
        all_programs()
            .into_iter()
            .map(|(name, prog)| (name, run_hybrid(&prog))),
    );
}

// A reader reads the frame through its read edge and keeps no copy: `q`
// reads `$C.f` into `x`, so `x` holds `lA`, but `q` holds no row keyed at
// `$C.f`, and so publishes nothing.
#[test]
fn a_reader_holds_no_frame_value_at_the_global() {
    let h = run_hybrid(&store_and_unrelated_load_program());
    assert_eq!(always_objs(&h, &p("q"), &lv("x")), set(&["{lA}"]));
    assert_eq!(global_keyed(&h, &p("q")), Vec::<String>::new());
    let q_pub: Vec<_> = h
        .pub_points()
        .iter()
        .filter(|(q, ..)| *q == p("q"))
        .collect();
    assert!(q_pub.is_empty(), "{q_pub:?}");
}

// A reader's callers do not inherit what it read: `q` publishes nothing
// about `$C.f`, so `top`, which calls `q`, holds nothing keyed at `$C.f`.
#[test]
fn a_reader_does_not_republish_to_its_callers() {
    let h = run_hybrid(&reader_called_program());
    assert_eq!(always_objs(&h, &p("q"), &lv("x")), set(&["{lA}"]));
    assert_eq!(published_about_globals(&h, &p("q")), Vec::<String>::new());
    assert_eq!(global_keyed(&h, &p("top")), Vec::<String>::new());
}

// `p`'s store goes up to the frame and nowhere else: `p` publishes no
// `pub_points` at `$C.f`, so its caller `top` holds nothing keyed at `$C.f`.
// The frame has `lA`, and an unrelated reader sees it.
#[test]
fn an_unconditional_store_into_a_global_is_not_published() {
    let h = run_hybrid(&storer_called_program());
    let cf = gp("C", "f", &[]);
    assert_eq!(always_objs(&h, &p("p"), &cf), set(&["{lA}"]));
    assert_eq!(pub_points_at_globals(&h, &p("p")), Vec::<String>::new());
    assert_eq!(global_keyed(&h, &p("top")), Vec::<String>::new());
    assert_eq!(always_objs(&h, &frame(), &cf), set(&["{lA}"]));
    assert_eq!(always_objs(&h, &p("q"), &lv("x")), set(&["{lA}"]));
}

// A guarded value stored into a global goes to the frame under `{true}`,
// from the procedure that stores it, and is not published: in
// `guarded_alloc_store_program`, `h` holds `lo@h` at `$C.f` only under
// `par_0@h : Y`, publishes nothing at `$C.f`, and the frame holds `lo@h`
// always, though no caller has discharged the guard. Neither caller holds
// anything at `$C.f`, and a reader gets `lo@h` always.
#[test]
fn a_guarded_store_into_a_global_goes_to_the_frame_unconditionally() {
    let h = run_hybrid(&guarded_alloc_store_program());
    let cf = gp("C", "f", &[]);
    assert_eq!(objs(&h, &p("h"), &cf), set(&["{lo@h}"]));
    assert_eq!(always_objs(&h, &p("h"), &cf), set(&[]));
    assert_eq!(pub_points_at_globals(&h, &p("h")), Vec::<String>::new());
    assert_eq!(published_about_globals(&h, &p("h")), Vec::<String>::new());
    assert_eq!(always_objs(&h, &frame(), &cf), set(&["{lo@h}"]));
    assert_eq!(global_keyed(&h, &p("mainY")), Vec::<String>::new());
    assert_eq!(global_keyed(&h, &p("mainZ")), Vec::<String>::new());
    assert_eq!(always_objs(&h, &p("reader"), &lv("y")), set(&["{lo@h}"]));
}

// The store rule looks in the frame: `st` stores at `$C.f.g`, and `$C.f`
// holds `$D.h` only in the frame (from `init`'s `$C.f = $D.h`). `st` never
// reads `$C.f`, so the store rule finds `$C.f ∋ $D.h` there or not at all.
// It gives `$D.h.g ⊇ v` in `st`, which pools, and `rd`, reading `$D.h.g`,
// sees `lV`.
#[test]
fn a_store_through_a_global_held_in_the_frame() {
    let h = run_hybrid(&store_through_frame_alias_program());
    let alias = h.points().iter().find(|(q, k, v, cs)| {
        *q == frame()
            && *k == gp("C", "f", &[])
            && *v == PtVal::Path(gp("D", "h", &[]))
            && cs.holds_always()
    });
    assert!(alias.is_some(), "frame: $C.f ∋ $D.h missing");
    assert_eq!(
        always_objs(&h, &frame(), &gp("D", "h", &["g"])),
        set(&["{lV}"])
    );
    assert_eq!(always_objs(&h, &p("rd"), &lv("y")), set(&["{lV}"]));
}

// A read through a prefix of a frame path lands at the extended
// destination: `q` reads `$C.f` into `x`, and the frame's `$C.f.g ∋ lA`
// lands at `x.g`, so `y = x.g` holds `lA`. `q` holds nothing keyed at
// `$C.f` or `$C.f.g`.
#[test]
fn a_read_through_a_prefix_lands_at_the_extended_destination() {
    let h = run_hybrid(&read_through_prefix_program());
    assert_eq!(
        always_objs(&h, &frame(), &gp("C", "f", &["g"])),
        set(&["{lA}"])
    );
    assert_eq!(always_objs(&h, &p("q"), &lv("x")), set(&["{lO}"]));
    assert_eq!(always_objs(&h, &p("q"), &lv("y")), set(&["{lA}"]));
    assert_eq!(global_keyed(&h, &p("q")), Vec::<String>::new());
}

// A read edge keeps its condition: in `q`, the store rule makes
// `par_0@q.f ⊇ $C.f` a read edge under `par_0@q : Y`, so the frame's
// `lA` lands at `par_0@q.f` under that guard, never always, and is
// published guarded. `main` passes a `Y`, discharges it, and gets `lA` at
// `o.f`. `q` holds nothing keyed at `$C.f`.
#[test]
fn a_read_edge_keeps_its_condition() {
    let h = run_hybrid(&guarded_read_program());
    let pf = AccessPath::param(0).field("f");
    assert_eq!(objs(&h, &p("q"), &pf), set(&["{lA}"]));
    assert_eq!(always_objs(&h, &p("q"), &pf), set(&[]));
    assert_eq!(global_keyed(&h, &p("q")), Vec::<String>::new());
    assert_eq!(objs(&h, &p("main"), &lv("o").field("f")), set(&["{lA}"]));
}

// A value at a global goes to the frame whatever its condition, so how late
// the unconditional store arrives after the guarded one changes nothing: for
// every `k`, `h` publishes nothing at a global, `main` holds nothing at one,
// and the frame holds `lo@h` always. (When publication skipped only a value
// that held always, `h` kept publishing the guarded value it saw first, for
// a long enough chain, and `main` instantiated it.)
#[test]
fn a_global_value_is_pooled_whatever_order_its_conditions_arrive_in() {
    for k in [0, 1, 4, 16, 32] {
        let h = run_hybrid(&late_unconditional_store_program(k));
        let cf = gp("C", "f", &[]);
        assert_eq!(always_objs(&h, &p("h"), &cf), set(&["{lo@h}"]), "K = {k}");
        assert_eq!(
            published_about_globals(&h, &p("h")),
            Vec::<String>::new(),
            "K = {k}"
        );
        assert_eq!(global_keyed(&h, &p("main")), Vec::<String>::new(), "K = {k}");
        assert_eq!(always_objs(&h, &frame(), &cf), set(&["{lo@h}"]), "K = {k}");
    }
}

// An edge into a global goes to the frame whatever its condition: in `h`
// the edge `$D.g.f ⊇ $C.f` arrives guarded and becomes unconditional `k + 1`
// copies later. However late, `h` holds the same rows at globals, none of
// them guarded, reads nothing from the frame at `$D.g.f` (a global
// destination reads nothing), publishes nothing about globals, and the frame
// has the edge and so `lA` at `$D.g.f`. `main`'s rows at globals are the
// same for every `k`.
#[test]
fn an_edge_into_a_global_is_pooled_whatever_order_its_conditions_arrive_in() {
    let dgf = gp("D", "g", &["f"]);
    let mut hs = BTreeSet::new();
    let mut mains = BTreeSet::new();
    for k in [0, 1, 4, 16, 32] {
        let h = run_hybrid(&late_unconditional_read_program(k));
        let mut rows = global_keyed(&h, &p("h"));
        rows.sort();
        assert!(rows.iter().all(|r| r.ends_with("{true}")), "K = {k}: {rows:?}");
        hs.insert(rows);
        assert_eq!(objs(&h, &p("h"), &dgf), set(&[]), "K = {k}");
        assert_eq!(
            published_about_globals(&h, &p("h")),
            Vec::<String>::new(),
            "K = {k}"
        );
        assert_eq!(always_objs(&h, &frame(), &dgf), set(&["{lA}"]), "K = {k}");
        let mut main = global_keyed(&h, &p("main"));
        main.sort();
        mains.insert(main);
    }
    assert_eq!(hs.len(), 1, "{hs:?}");
    assert_eq!(mains.len(), 1, "{mains:?}");
}

// A flow out of a global keeps its condition: `q` returns `$C.f` only under
// `par_0@q : Y`, so it publishes `ret ⊇ $C.f` and `ret ∋ lA` under that
// guard and never always. `mainY` discharges it and gets `lA` at `s`;
// `mainZ` does not.
#[test]
fn a_guarded_read_of_a_global_into_the_return_stays_guarded() {
    let h = run_hybrid(&guarded_read_into_ret_program());
    let ret = AccessPath::ret_slot(0);
    let cf = gp("C", "f", &[]);
    let pub_edges: Vec<_> = h
        .pub_edge()
        .iter()
        .filter(|(q, a, b, _)| *q == p("q") && *a == ret && *b == cf)
        .map(|(.., cs)| cs.clone())
        .collect();
    assert!(
        !pub_edges.is_empty() && pub_edges.iter().all(|cs| !cs.holds_always()),
        "{pub_edges:?}"
    );
    let la = PtVal::Tag(alloc("lA"));
    let pub_points: Vec<_> = h
        .pub_points()
        .iter()
        .filter(|(q, a, v, _)| *q == p("q") && *a == ret && *v == la)
        .map(|(.., cs)| cs.clone())
        .collect();
    assert!(
        !pub_points.is_empty() && pub_points.iter().all(|cs| !cs.holds_always()),
        "{pub_points:?}"
    );
    assert_eq!(always_objs(&h, &p("mainY"), &lv("s")), set(&["{lA}"]));
    assert_eq!(objs(&h, &p("mainZ"), &lv("s")), set(&[]));
}

// A flow into a global through a call drops the call's condition too: `q`
// decides `x.put(a)` to `Y.put` only under `par_0@q : Y`, so it holds `lA`
// at `$C.f` only under that guard. The frame holds `lA` at `$C.f` always,
// straight from `q`: `q` publishes nothing about `$C.f`, and `main`, which
// discharges the guard, holds nothing there.
#[test]
fn a_store_into_a_global_under_a_guarded_call_pools_unconditionally() {
    let h = run_hybrid(&store_under_guarded_call_program());
    let cf = gp("C", "f", &[]);
    assert_eq!(rendered(&h.summaries(), "Y.put"), ["$C.f ⊇ par_1@Y.put"]);
    assert_eq!(objs(&h, &p("q"), &cf), set(&["{lA}"]));
    assert_eq!(always_objs(&h, &p("q"), &cf), set(&[]));
    assert_eq!(published_about_globals(&h, &p("q")), Vec::<String>::new());
    assert_eq!(global_keyed(&h, &p("main")), Vec::<String>::new());
    assert_eq!(always_objs(&h, &frame(), &cf), set(&["{lA}"]));
}

// The frame's store through a parameter (`MultiFormatReader.decode` in
// remote_control_smack): `dec` puts its parameter in `$M.m`, and the store
// `$M.m.g ⊇ $E.e` and the load `$F.f ⊇ $M.m.h` are frame edges. `dec` gets
// both as if they were its own: the store `par_0.g ⊇ $E.e`, a read edge
// through which `par_0.g` holds the frame's `lA`, and the load: `$M.m.h ∋
// par_0.h` (and `$M.m.g ∋ par_0.g`, the frame uses `$M.m.g` too) and,
// through the frame edge, `$F.f ∋ par_0.h`, all published under `{true}` as
// flows into globals from a parameter. So `main`, which
// passes `o`, gets `lA` at `o.g`, and its own `lB` at `o.h` reaches `$F.f`
// and an unrelated reader of it.
#[test]
fn a_frame_store_through_a_parameter_held_at_a_global() {
    let h = run_hybrid(&frame_store_through_param_program());
    let mut dec = rendered(&h.summaries(), "dec");
    dec.sort();
    assert_eq!(
        dec,
        [
            "$F.f ⊇ par_0@dec.h",
            "$M.m ⊇ par_0@dec",
            "$M.m.g ⊇ par_0@dec.g",
            "$M.m.h ⊇ par_0@dec.h",
            "par_0@dec.g ⊇ $E.e",
            "par_0@dec.g ⊇ {lA}",
        ]
    );
    assert_eq!(always_objs(&h, &p("main"), &lv("y")), set(&["{lA}"]));
    assert_eq!(always_objs(&h, &frame(), &gp("F", "f", &[])), set(&["{lB}"]));
    assert_eq!(always_objs(&h, &p("rd"), &lv("z")), set(&["{lB}"]));
    assert_eq!(frame_non_global_paths(&h), Vec::<String>::new());
}

// A parameter held at a global reaches the frame's store through a frame
// edge: `dec` holds `par_0` at `$B.b.f`, and the store is below `$A.a.f`.
// The frame's own store rule moves it onto `$B.b.f.g`, since the frame's
// `$A.a ∋ $B.b`, and from there it lands at `par_0.g` in `dec`, so `main`
// gets `lA` at `o.g`. The frame's `$A.a.f ∋ $B.b.f` gives `dec` the load
// `$A.a.f ∋ par_0` too.
#[test]
fn a_frame_store_through_a_parameter_aliased_by_a_frame_edge() {
    let h = run_hybrid(&frame_store_through_aliased_param_program());
    let dec = rendered(&h.summaries(), "dec");
    for row in ["$A.a.f ⊇ par_0@dec", "par_0@dec.g ⊇ $E.e", "par_0@dec.g ⊇ {lA}"] {
        assert!(dec.iter().any(|r| r == row), "{row} missing from {dec:?}");
    }
    assert_eq!(always_objs(&h, &p("main"), &lv("y")), set(&["{lA}"]));
    assert_eq!(frame_non_global_paths(&h), Vec::<String>::new());
}
